V21-OPEN
# L187-mixer-app-mute

## Ownership
May edit crates/flamewm-shell/src/taskbar/status/audio.rs and ui/shell/audio.html. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist.

## Mission
Mixer Applications tab: per-app mute toggle button wired to the existing per-stream mute request; icon reflects state; cite file:line.

## Evidence
Source scan found the requested behavior already wired; no production change was needed:
- `crates/flamewm-shell/src/taskbar/status/audio.rs:333-409` resolves `stream:<id>` and builds the revision-/generation-fenced `SetMute` request.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs:259-286` resolves the displayed Applications row, inverts its confirmed mute state, and routes the request.
- `crates/flamewm-shell/src/projection/audio.rs:139-143` projects the muted/unmuted icon visibility from row state.
- `ui/shell/audio.html:57-58` declares the per-slot mute control/action and both icons; the same pattern is present for slots 2–4.
- `crates/flamewm-shell/src/quick_controls/host/audio_routing_tests.rs:217-233` contains an existing source-level assertion that Applications mute targets the stream.

Reference-first: `.vendor` has no matching `VolumeSlider.qml` or mute implementation found by bounded filename/content searches; no local relevant vendor precedent or revision/license could be recorded. No code copied.

## Status
Partial — mission behavior already exists in the current source. No production files changed and `V21-OPEN` remains. No builds, tests, apps, profiling, or runtime checks were run.

## Blockers
The row mute button's `aria-label` is static `"Mute"` in `ui/shell/audio.html:57` (also slots 2–4), even when the confirmed state is muted; fixing it requires state-dependent projection in `crates/flamewm-shell/src/projection/audio.rs`, outside this unit's ownership. Existing icon state and stream action are wired correctly.

## Next worst problems found
State-dependent accessible mute/unmute naming is missing; request the projection owner to set the label from `row.muted` alongside the icon visibility.

## Future acceptance observations
Observe an Applications row toggling mute and unmute against its actual stream; confirm the icon follows confirmed state and the accessible action name reports the inverse action. No runtime evidence was collected here.
