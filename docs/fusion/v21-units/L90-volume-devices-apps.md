V21-OPEN
# L90-volume-devices-apps

## Ownership
Sole writer: crates/flamewm-shell/src/taskbar/status/audio.rs and ui/shell/audio.html. Re-read before each edit; minimal coherent change; land code and wire every caller; if a needed file is outside this list and no other unit names it, you may edit it (record it). Never stop for permission.

## Mission
Mixer Devices|Applications tab: per-row percent label right-aligned, mute button glyph, default-device marker; keep visible_rows memo intact (key unchanged).

## Evidence
- Source inspection: `audio.rs` row projection includes mute and default state; `audio.html` already contains separate on/off mute icon elements and Devices/Applications controls. Default is rendered as ` · Default` by `projection/audio.rs`.
- `.vendor` scan: no local `plasma-pa` precedent found; no upstream code copied.
- visible_rows cache memo/key unchanged: `(revision, server_generation, tab, scroll_offset)`.
- Status: implemented row percent right alignment; mute glyph and default marker were already wired in the shared audio projection.
- Files changed: `crates/flamewm-shell/src/taskbar/status/audio.rs`, `ui/shell/audio.html`, this unit file.
- Blockers: source-only restrictions prohibit compilation, checks, tests, runtime verification, and adding/running tests.
- Next issues/future acceptance: source review confirms mute button icon elements are already toggled by the audio projection, so no additional glyph change was necessary. Verify UI alignment/default marker/mute glyph and mixer controls under keyboard interaction, device changes, scaling and RTL in an authorized future phase.
