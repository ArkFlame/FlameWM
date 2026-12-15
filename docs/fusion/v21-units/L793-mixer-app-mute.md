V21-OPEN
# L793 mixer per-app mute button

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. A feature that is fully wired end to end, up to ~120 changed lines across at most 3 files. Do NOT change signatures/return types of shared fns, tested comparators, constants, existing key semantics; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant sections first. Write file:line evidence of the missing piece BEFORE editing. If after max 10 files the piece exists already, record that and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Handoff section 5: Applications tab per-app mute. Verify the app stream row has a mute button wired to the audio backend stream mute; wire missing link only.

## Status

V21-OPEN — source-only hot-path review found the requested behavior already wired; no production change was needed.

### Changed paths

- `docs/fusion/v21-units/L793-mixer-app-mute.md` — appended source evidence and status.

### Source evidence

- `ui/shell/audio.html:58-94` gives each row a `audio.slot.N.mute` action and separate mute-on/mute-off icons.
- `crates/flamewm-shell/src/projection/audio.rs:71-84,112-149` obtains current visible rows for the selected tab and projects `row.muted` to the corresponding icon while projecting volume separately.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs:346-380` resolves the action to the currently visible row, toggles from `row.muted`, and dispatches with `percent: None`.
- `crates/flamewm-shell/src/taskbar/status/audio.rs:383-438` validates `stream:<id>` against snapshot streams and routes to `AudioTarget::Stream`; `volume_action` handles `(None, Some(muted))` as mute, separate from volume (lines 442-459).
- Existing per-app volume routing is owned by `crates/flamewm-shell/src/taskbar/tasks/app_volume.rs:59`; the mixer action uses the same stream row route.

### Review / next

The UI action, selected-tab row lookup, stream identity validation, mute-only backend request, and snapshot icon projection form a complete path; no defect was found to repair. No production files changed. Next: no source action; runtime acceptance remains deferred.

### Checks

No builds, tests, runtime commands, or git commands were run, as required. This is static source evidence, not runtime verification.
