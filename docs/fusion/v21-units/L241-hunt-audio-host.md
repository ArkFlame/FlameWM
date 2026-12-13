V21-OPEN
# L241-hunt-audio-host

## Ownership
May edit crates/flamewm-shell/src/audio_host.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in audio host (slider ack, mute/boost, endpoint refresh). Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

## Status: partial

- Files changed: none.
- Blocker: the assigned source file `crates/flamewm-shell/src/audio_host.rs` is absent, and `rg` found no `audio_host` references under `crates`; the assigned audio-host implementation cannot be inspected or safely edited.
- Next worst problems found: none assessed; the audio host was unavailable.
- Future acceptance observations: restore or identify the canonical audio-host source; then verify slider acknowledgements reconcile accepted/rejected values, mute and boost preserve backend limits, and endpoint refresh invalidates stale state.
- Source lookup also found audio-related files in `quick_controls/host/`, `taskbar/status/`, `projection/`, and `flamewm-integrations-linux/`; these are outside this unit's ownership and were not inspected or changed.
- Reference evidence: none; no implementation was possible.
- Checks: no build, test, or runtime commands were run, as required.
