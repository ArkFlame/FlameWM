V21-OPEN
# L362 mixer app row mute

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
 crates/flamewm-shell/src/** audio applications tab: per-application mute toggle must call the existing per-stream mute SystemAction, show muted icon state from the snapshot, and not change volume value. Wire what is missing.

## Status

Partial / not landed. V21-OPEN retained because no useful production code was landed; read-only source review found no defect to repair within this unit.

### Files changed

- None.

### No-defect evidence

- `project_audio_full` in `crates/flamewm-shell/src/projection/audio.rs` reads each visible row's snapshot `muted` state and shows the corresponding `-mute-icon-on` or `-mute-icon-off`. It projects the row's `volume_percent` independently to the displayed value and slider.
- `helper_control_request` in `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` resolves `audio.slot.N.mute` against the selected tab's visible rows, flips that row's mute state, and calls `system_action_for_row` with `percent: None`. `system_action_for_row` in `crates/flamewm-shell/src/taskbar/status/audio.rs` resolves `stream:<id>` to `AudioTarget::Stream`; `volume_action` emits `SystemAction::SetMute` for `(None, Some(muted))`, not a volume action.
- `ui/shell/audio.html` binds each row's mute button to `audio.slot.N.mute` and provides separate muted/unmuted icon elements.

### Blockers

- No missing production behavior was identified in the reviewed source. No source changes were made; static inspection does not verify compilation or runtime behavior.

### Next worst problems

- None established within this unit's scope.

### Future acceptance observations (not tests)

- In an explicitly authorized runtime-verification phase, observe an Applications-row mute and unmute dispatching the stream mute action, the icon reflecting the resulting snapshot, and the displayed volume remaining unchanged; also observe reconciliation of an external mute-state change.
