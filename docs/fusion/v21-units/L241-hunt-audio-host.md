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

## Status: partial (second pass)

- Re-verified: `crates/flamewm-shell/src/audio_host.rs` is still absent; `rg --files` finds no `audio_host` file anywhere in the checkout. The audio host lives in `quick_controls/host/{audio_input,helper_events,tick,projection,snapshot,run}.rs` plus `taskbar/status/audio.rs` and `projection/audio.rs`, owned by L06/L25/L36/L227/L247 and being edited concurrently (mtimes within the last minutes), so this unit cannot edit them.
- Files changed: `docs/fusion/v21-units/L241-hunt-audio-host.hub.md` (new; exact patches for the three defects below) and this unit file.
- Defects found and delivered through the hub (source-confirmed, read-only hunt):
  1. `helper_events.rs`/`audio_input.rs`/`snapshot.rs`: an audio drag is identified by slot, so a stream/endpoint refresh during the drag retargets motion writes to another row; failing input: drag stream A while a new stream sorts above it.
  2. `projection.rs` `select_audio_tab`: switching Devices/Applications keeps `audio_focus_slot` and `audio_key_base`, so the next key step adjusts an unrelated row of the new tab.
  3. `audio_input.rs` `key_base`: the last keyed target is reused even after an external volume change reached the projection; failing input: stream at 50, Up, external set to 20, Up steps to 52 instead of 21.
- Next worst problems found: `projection/audio.rs` still projects with `AudioSettings::slider_spec` and an inline `endpoint:source:` test instead of `row_slider_spec`/`row_is_input` (already requested by `L120-mixer-routing.hub.md`); the audio popup has no local drag preview, so the thumb only moves on the backend snapshot.
- Blockers: assigned source file absent; every audio-host path is owned by another unit.
- Future acceptance observations: verify drag identity survives stream reorder and cancels on device removal; tab switch clears the focus ring; a key repeat after an external change steps from the projected value.
- Checks: no build, test, or runtime commands were run; source-only phase.
