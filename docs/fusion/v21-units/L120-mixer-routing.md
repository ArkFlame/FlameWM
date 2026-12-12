V21-OPEN
# L120-mixer-routing

## Ownership
May edit crates/flamewm-shell/src/quick_controls/**, taskbar/status/audio.rs, ui/shell/audio.html. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert or rewrite code already committed by others (git log -p the file first). If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Mixer Devices|Applications: per-app output routing menu action and input device mute/boost rows wired through existing audio helper requests; no fake controls.

## Evidence
