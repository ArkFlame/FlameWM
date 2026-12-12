V21-OPEN
# L241-hunt-audio-host

## Ownership
May edit crates/flamewm-shell/src/audio_host.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in audio host (slider ack, mute/boost, endpoint refresh). Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
