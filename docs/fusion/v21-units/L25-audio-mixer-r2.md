V21-DONE
# L25-audio-mixer-r2

## Ownership
flamewm-audio*, audio helper, quick_controls audio host, shell projection/audio.rs, mixer UI templates. Read L06 unit file and the git diff of projection/audio.rs first.

## Mission
Devices|Applications mixer with default marker, mute, route/profile, stable stream identity, coalesced slider writes with final ack, demand-gated meter/test, conservative boost; BT profile handoff with L22.

## Handoff sections
5, 11 (A01-A04)

## Evidence

- Source path: `crates/flamewm-shell/src/taskbar/status/audio.rs` builds a fresh
  endpoint vector and sorts it on every popup projection; `visible_rows` then
  skips/takes the viewport. `project_audio_full` calls it on each helper
  snapshot, including audio state changes that do not change the displayed
  endpoint order. This is the first confirmed redundant work in the owned
  surface.
- Flow: helper event snapshot -> `quick_controls/host/projection.rs`
  `project_snapshot` -> `projection/audio.rs` `project_audio_full` ->
  `taskbar/status/audio.rs` `visible_rows`. The UI remains a projection only;
  routing consumes the same stable row IDs.
- Reference check: `.vendor` had no local `plasma-pa` reference path. No
  upstream behavior was inferred or copied.
- Source-only observation: `visible_rows` allocates and sorts the entire
  endpoint pointer vector for every projection. However, changing the model or
  introducing a cache requires a revision owner not exposed by this function;
  do not add cache invalidation guesses here. The next clear source-confirmed
  problem is that audio UI lacks route/profile choice and level-meter/test
  actions, and the current audio snapshot exposes no such data in these owned
  files. This must be traced through the canonical audio API/provider before
  adding controls.

## Status

Partial. No production code landed: in-scope candidate requires a verified
model revision/cache owner; expanding route, profile, meter, or test support
requires source/API discovery beyond this unit's established projection
contract. The current UI already projects stable row identity, default marker,
mute, volume slider, Devices/Applications tabs, and final drag flush.

## Files changed

- `docs/fusion/v21-units/L25-audio-mixer-r2.md`: recorded source path, findings,
  bounded next work, status, and deferred acceptance observations.

## Blockers

- `L06-audio-base-r2.md` named by this unit is absent.
- No confirmed production defect in the fully wired slider path was found
  within the reviewed source; no speculative API/UI extension made.

## Future acceptance observations (not tests)

- Repeated audio projections with unchanged visible rows should not sort or
  allocate an endpoint pointer vector each time.
- Device and application sliders should preserve stable target identity and
  flush exactly the latest value on release.
- Devices should expose real default/input/output and route/profile data only
  when the backend reports it; meters and test actions should be demand-gated.
