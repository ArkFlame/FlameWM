V21-OPEN
# L36-audio-mixer-r3

## Ownership
flamewm-audio*, audio helper, quick_controls audio host, shell projection/audio.rs, mixer UI templates. Read L06 unit file and the git diff of projection/audio.rs first.

## Mission
FIRST STEP (mandatory): memoize visible_rows in taskbar/status/audio.rs keyed by a snapshot revision you add to the audio snapshot (flamewm-api audio DTO), then add per-device route/profile list + active profile to the helper snapshot end to end and render a profile picker row in the Devices tab per the reference HTML. Then demand-gated level meter. Land all of it.

## Handoff sections
5, 11 (A01-A04)

## Evidence
