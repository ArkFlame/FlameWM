V21-OPEN
# L187-mixer-app-mute

## Ownership
May edit crates/flamewm-shell/src/taskbar/status/audio.rs and ui/shell/audio.html. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist.

## Mission
Mixer Applications tab: per-app mute toggle button wired to the existing per-stream mute request; icon reflects state; cite file:line.

## Evidence
Current-source inspection confirms the requested production behavior is already wired:
- `crates/flamewm-shell/src/taskbar/status/audio.rs:429-468` resolves `stream:<id>` against the live audio snapshot and builds a revision-, audio-generation-, and server-generation-fenced `SetMute` request.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs:264-295` resolves the displayed row from the selected audio tab and sends the inverse of its confirmed mute state.
- `crates/flamewm-shell/src/projection/audio.rs:112-143` projects each row's confirmed mute state to the corresponding on/off icon.
- `ui/shell/audio.html:50-90` declares all four per-row mute actions and muted/unmuted icons.
- `crates/flamewm-shell/src/quick_controls/host/audio_routing_tests.rs:217-233` contains an existing source-level assertion for stream mute routing (not run).

Reference-first: bounded `.vendor` search found no directly relevant implementation used to inform a change; no vendor code was copied. Since the production behavior already satisfies this mission, no reference was needed to invent or adapt a mechanism.

Route evidence: loaded `lean-code`, `no-adhoc-scripts`, `flamewm-source-first`, and `flamewm-rust-systems`; all-FlameWM source-first route, with Rust systems applicable if source changes were needed. Workspace metadata in `Cargo.toml:5-8` gives version `0.2.48`, edition 2024, MSRV 1.89. The `scripts/version` helper invokes Python, so it was inspected but not run under the absolute Python prohibition. Git state was not inspected because the task explicitly forbids Git.

## Status
Partial — mission behavior already exists in current source, so no production change was justified. No production files changed; `V21-OPEN` remains because no useful code was landed. No builds, tests, apps, profiling, or runtime checks were run.

## Files changed
- `docs/fusion/v21-units/L187-mixer-app-mute.md` — refreshed source evidence, constraints, and completion notes.

## Blockers
The row mute button's `aria-label` is static `"Mute"` in `ui/shell/audio.html:57` and corresponding rows 2–4, including while currently muted. Correctly presenting a state-dependent inverse action name requires projection logic in `crates/flamewm-shell/src/projection/audio.rs`, outside this unit's ownership; do not edit that file in this assignment. Existing icon state and stream action are wired correctly.

## Next worst problems found
State-dependent accessible mute/unmute naming is missing; assign the projection owner to project the action name from `row.muted` alongside icon visibility.

## Future acceptance observations
Observe an Applications row toggling mute and unmute against its actual stream; confirm the icon follows confirmed state and the accessible action name reports the inverse action. Existing behavior was only inspected statically; no runtime evidence was collected.
