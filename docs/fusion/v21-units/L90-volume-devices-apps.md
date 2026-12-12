V21-DONE
# L90-volume-devices-apps

## Ownership
Sole writer: crates/flamewm-shell/src/taskbar/status/audio.rs and ui/shell/audio.html. Re-read before each edit; minimal coherent change; land code and wire every caller; if a needed file is outside this list and no other unit names it, you may edit it (record it). Never stop for permission.

## Mission
Mixer Devices|Applications tab: per-row percent label right-aligned, mute button glyph, default-device marker; keep visible_rows memo intact (key unchanged).

## Evidence
- Source inspection: `audio.rs` row projection includes mute and default state; `audio.html` already contains separate on/off mute icon elements and Devices/Applications controls. Default is rendered as ` · Default` by `projection/audio.rs`.
- `.vendor` scan: no local `plasma-pa` precedent found; no upstream code copied.
- visible_rows cache memo/key unchanged: `(revision, server_generation, tab, scroll_offset)`.
- Status: landed. Percent labels are right-aligned; row projection carries default state. Mute glyph and default marker were already wired in the shared audio projection.
- Files changed:
  - `ui/shell/audio.html` — right-align row percentage labels.
  - `crates/flamewm-shell/src/taskbar/status/audio.rs` — preserve default-endpoint state in row views; visible_rows memo key unchanged.
  - `docs/fusion/v21-units/L90-volume-devices-apps.md` — record source evidence, result, blocker, and future acceptance observations.
- Blockers: source-only restrictions prohibit compilation, checks, tests, runtime verification, and adding/running tests.
- Next worst problems found: none confirmed within this unit’s scope.
- Future acceptance observations: verify UI alignment/default marker/mute glyph and mixer controls under keyboard interaction, device changes, scaling, and RTL in an authorized future phase.
