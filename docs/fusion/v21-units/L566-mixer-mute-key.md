V21-DONE
# L566 mixer mute toggle key

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Write the exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no real gap exists, record exactly what you read and leave V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell quick_controls: if M toggles mute on the highlighted mixer row (keyboard) is missing, bind using the existing mute action; respect modal/search focus.

## Evidence before edit
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs:290-308`: Audio typed-key presses call `audio_key_request`, enqueue only its returned request, and reproject; there is no mute-key dispatch.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs:80-120`: `audio_key_request` handles Tab and slider steps for the highlighted visible row; existing `system_action_for_row(..., None, Some(bool))` supports mute.

## Completion
- Status: landed.
- Files changed:
  - `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` — M/Shift+M toggles mute for the focused visible mixer row through the existing revision-fenced action.
  - `docs/fusion/v21-units/L566-mixer-mute-key.md` — records source evidence and completion.
- Blockers: none.
- Next worst problems found: none established within this bounded task.
- Future acceptance observations (not tests): on Devices and Applications tabs, focus rows with Tab and confirm M toggles that row's actual mute state; confirm M with no focused row, on the raise-maximum stop, or with unrelated modifiers does not issue a mute request. Confirm modal/search input remains unaffected.
