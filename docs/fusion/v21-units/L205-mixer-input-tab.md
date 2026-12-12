V21-DONE
# L205-mixer-input-tab

## Ownership
May edit crates/flamewm-shell/src/quick_controls/host/audio_input.rs and ui/shell/audio.html (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Mixer: input device volume slider and mute under the Devices tab, same slider final-ack path as output; cite file:line.

## Route
- Loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, `flamewm-reference-mining`, and `no-adhoc-scripts`; source trace kept within the assigned files and existing owners.

## Evidence
- No production edits were needed: the requested input-device controls are already connected through the shared audio-row path.
- `crates/flamewm-shell/src/taskbar/status/audio.rs:185-204,218-233,236-282` orders Devices rows as default output, other outputs, then inputs; visible rows are shared by projection and host routing.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs:136-168` converts pointer position to a clamped slider percent and builds a row-specific request. Lines 255-286 resolve the displayed row and route mute/volume commands through `system_action_for_row`.
- `crates/flamewm-shell/src/taskbar/status/audio.rs:333-409` resolves stable endpoint IDs, including source endpoints, and creates revision-/generation-fenced volume and mute actions.
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs:23-55,274-296` throttles drag writes and flushes the pending final value on release; the same handler covers all row kinds.
- `ui/shell/audio.html:50-58` supplies the first slot's slider and mute action nodes (slots 2-4 repeat the same controls); `crates/flamewm-shell/src/projection/audio.rs` projects the row label, percent, input icon and confirmed mute icon from the selected row.
- Reference search: no relevant vendor precedent was identified; no vendor code copied.

## Changed paths
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` — existing shared slot routing, pointer-to-percent request, and mute dispatch cover input endpoint rows.
- `ui/shell/audio.html` — existing per-slot slider and mute action controls serve Devices rows.
- `docs/fusion/v21-units/L205-mixer-input-tab.md` — records landed source evidence and limits.

## Blockers
- None identified in the scoped source path. No runtime behavior was exercised; the status reflects existing source wiring, not runtime verification.

## Next worst source-confirmed problems
- `ui/shell/audio.html:57` gives each mute button the static accessible name `"Mute"` even when the confirmed state is muted; state-dependent naming needs projection ownership outside this unit's paths.

## Future acceptance observations
- Observe a non-default input endpoint in Devices; confirm slider and mute target that exact source endpoint and the UI reconciles to confirmed backend state.
- Drag an input slider and observe immediate thumb movement, bounded/coalesced writes, exactly one final pending-value dispatch on release, and correction after rejection or external change.
- Confirm source/default changes reproject the correct input row without confusing same-number sink/source IDs.
- No tests, builds, applications, profiling, or runtime verification were run (source-only constraint).
