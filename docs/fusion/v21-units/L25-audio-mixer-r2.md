V21-OPEN
# L25-audio-mixer-r2

## Ownership
flamewm-audio*, audio helper, quick_controls audio host, shell projection/audio.rs, mixer UI templates. Read L06 unit file and the git diff of projection/audio.rs first.

## Mission
Devices|Applications mixer with default marker, mute, route/profile, stable stream identity, coalesced slider writes with final ack, demand-gated meter/test, conservative boost; BT profile handoff with L22.

## Handoff sections
5, 11 (A01-A04)

## Evidence

- Source path: `crates/flamewm-shell/src/taskbar/status/audio.rs` builds a fresh
  ordered endpoint iteration; `ordered_endpoints` uses three stable filtered
  passes, and `visible_rows` creates only visible `RowSource`s. It caches the
  result keyed by `VisibleRowsKey` and scroll offset.
- Flow: helper event snapshot -> `quick_controls/host/projection.rs`
  `project_snapshot` -> `projection/audio.rs` `project_audio_full` ->
  `taskbar/status/audio.rs` `visible_rows`. Event routing is through
  `host/helper_events.rs`; `audio_input.rs` resolves keys, pointers, and slot
  commands through the same row projection and stable IDs. UI remains a
  projection only.
- Reference check: `.vendor` had no local `plasma-pa` reference path. No
  upstream behavior was inferred or copied.
- Functions examined: `ordered_endpoints`, `tab_row_count`, `tab_rows`,
  `visible_rows`, `project_audio_full`, `scroll_audio_rows`,
  `audio_key_request`, `audio_pointer_request`, `helper_control_request`,
  `select_audio_tab`, `tick_host`, `system_reprojection_needed`, and
  `VirtualListModel::visible_range`.
- The previously alleged full-vector sort/allocation is not present in current
  source. On audio snapshot changes, open-popup reprojection is guarded by
  `system_reprojection_needed`; application rows slice the streams and device
  rows scan provider order in rank passes. `VirtualListModel::visible_range`
  clamps stale offsets when row counts shrink.
- Next worst observations are absent route/profile selection and meter/test
  actions; the reviewed projection uses the currently available snapshot
  fields, so no active source-confirmed defect was found to safely implement.

## Status

OPEN. Broader source scan found no confirmed production defect within the
available audio projection and host contracts. No speculative backend/API
extension was made.

## Files changed

- `docs/fusion/v21-units/L25-audio-mixer-r2.md`: updated source evidence,
  examined functions, status, blockers, and future acceptance observations.

## Blockers

- `L06-audio-base-r2.md` named by this unit is absent.
- Route/profile, meter, and test actions require canonical provider/API
  discovery; no relevant local `.vendor` precedent was found.

## Future acceptance observations (not tests)

- Repeated audio projections should retain bounded visible-row materialization
  and stable row identity without sorting or allocating the full endpoint set.
- Device and application sliders should preserve stable target identity and
  flush exactly the latest value on release.
- Devices should expose real default/input/output and route/profile data only
  when the backend reports it; meters and test actions should be demand-gated.
